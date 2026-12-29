//! Two people in one channel. Bob has the client under test. Alice reads the real
//! log and has no store.
#![allow(dead_code, reason = "each test file takes its part")]
use crate::common::{Grown, request};
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Provider, Transport};
use agora_contract::{
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId, RequestId},
    policy::{Class, Policy, Writers},
    relay::{Chain, Code, Entry, Kind, Page, Position, Progress},
};
use agora_core::{
    frame::{Author, open},
    group::{Group, Identity, Snapshot},
};
use openmls_traits::random::OpenMlsRand;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
};

type Twist = Box<dyn FnOnce(&mut Page)>;
/// The real relay, which can fail once in each of these ways.
pub struct Link<'a> {
    g: &'a Grown,
    device: &'a DeviceId,
    /// The relay takes the next POST and its answer is lost.
    pub lose: Cell<bool>,
    /// Given in place of the next answer to a POST, which the relay never sees.
    instead: Cell<Option<(u16, String)>>,
    /// Done to the next page of the log.
    twist: Cell<Option<Twist>>,
}
impl<'a> Link<'a> {
    pub fn new(g: &'a Grown, device: &'a DeviceId) -> Self {
        let (lose, instead, twist) = (Cell::new(false), Cell::default(), Cell::default());
        Self { g, device, lose, instead, twist }
    }
    pub fn answer(&self, status: u16, body: &str) {
        self.instead.set(Some((status, body.to_owned())));
    }
    pub fn twist(&self, how: impl FnOnce(&mut Page) + 'static) {
        self.twist.set(Some(Box::new(how)));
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
        if post && let Some((status, body)) = self.instead.take() {
            return Ok((status, body.into_bytes()));
        }
        let answer =
            self.g.world.send(self.device, method, path, body).map_err(|_| Error::Transport)?;
        if post && self.lose.replace(false) {
            return Err(Error::Transport);
        }
        if path.contains("/entries?after=")
            && let Some(twist) = self.twist.take()
        {
            let mut page = serde_json::from_slice(&answer.body).unwrap();
            twist(&mut page);
            return Ok((200, serde_json::to_vec(&page).unwrap()));
        }
        Ok((answer.status, answer.body))
    }
}

pub fn people(g: &Grown) -> (Identity<'_>, Identity<'_>) {
    let alice = Identity { device: &g.admin.id, pair: &g.admin.key };
    (alice, Identity { device: &g.member.id, pair: &g.member.key })
}
pub fn now(g: &Grown) -> Snapshot<'_> {
    Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap()
}
/// Alice signs an entry and posts it.
pub fn post(
    g: &Grown,
    log: &LogId,
    chain: &mut Chain,
    detail: Detail,
    content: Vec<u8>,
) -> (Entry, Position) {
    let (device, request) = (&g.admin.id, request());
    let env = Envelope { log, device, request: &request, cites: chain.position() };
    let header = Header { directory: Grown::point(&g.ledger), detail };
    let author = Author { device, key: &g.admin.key.seed };
    let append = author.sign(&AwsLc, env, &header, content).unwrap();
    let entry = g.world.post(device, log, &append).unwrap();
    let position = chain.read(&entry).unwrap();
    (entry, position)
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
pub fn pair(g: &Grown) -> Pair {
    let (log, mut chain) = g.channel();
    let (a, b) = (Provider::default(), Provider::default());
    let (alice, bob) = people(g);
    let bytes = Policy {
        channel: log.clone(),
        name: "team".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    }
    .write()
    .unwrap();
    let policy = g.admin.authority().policy(&AwsLc, &bytes).unwrap();
    let mut first = alice.create(&a, &log, now(g), &policy).unwrap();
    let package = bob.package(&b).unwrap();
    let (change, welcome) = first.invite(&a, &alice, now(g), bob.device, &package).unwrap();
    let (change, pos) = post(g, &log, &mut chain, Detail::Change, change);
    open(&AwsLc, &log, &change, &alice.pair.key).unwrap();
    first.apply_change(&a, &g.ledger, &change).unwrap();
    let detail = Detail::Welcome {
        to: vec![bob.device.clone()],
        change: Point { number: change.number, digest: pos.digest },
    };
    let (welcome, _) = post(g, &log, &mut chain, detail, welcome);
    let second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    Pair { log, chain, a, first, b, second }
}
/// A new directory of the build tree for one store.
pub fn root() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(request().as_str());
    fs::create_dir(&dir).unwrap();
    dir
}
pub fn refused(client: &mut Client, link: &Link) -> Code {
    match client.flush_one(link) {
        Err(Error::Refused(refusal)) => refusal.error_code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

pub struct Alice<'a> {
    g: &'a Grown,
    pub log: LogId,
    chain: Chain,
    p: Provider,
    group: Group,
    /// The notes of Bob as she reads them, or why she cannot.
    pub heard: Vec<String>,
}
impl Alice<'_> {
    pub fn catch_up(&mut self) {
        let (g, after) = (self.g, self.chain.position().number.get());
        for e in g.world.page(&g.admin.id, &self.log, after).unwrap() {
            self.chain.read(&e).unwrap();
            if e.kind == Kind::Note && e.device == g.member.id {
                let read = self.group.read(&self.p, &g.ledger, &e);
                self.heard.push(match read {
                    Ok(text) => String::from_utf8(text).unwrap(),
                    Err(why) => format!("{why:?}"),
                });
            }
        }
    }
    pub fn say(&mut self, text: &[u8]) -> Entry {
        self.catch_up();
        let (g, uid) = (self.g, request());
        let (alice, _) = people(g);
        let cites = self.chain.position();
        let env = Envelope { log: &self.log, device: alice.device, request: &uid, cites };
        let note = self.group.write(&self.p, &alice, now(g), env, text).unwrap();
        let entry = g.world.post(alice.device, &self.log, &note).unwrap();
        self.chain.read(&entry).unwrap();
        entry
    }
    /// A change that counts: notes encrypted before it can no longer be read.
    pub fn rename(&mut self) -> Entry {
        self.change(|policy| policy.name = "renamed".to_owned().try_into().unwrap())
    }
    pub fn change(&mut self, how: impl FnOnce(&mut Policy)) -> Entry {
        self.catch_up();
        let g = self.g;
        let mut policy = self.group.policy().policy.clone();
        how(&mut policy);
        policy.replaces = Some(self.group.policy().digest);
        let policy = g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap();
        let change = self.group.change_policy(&self.p, &people(g).0, now(g), &policy).unwrap();
        let (change, _) = post(g, &self.log, &mut self.chain, Detail::Change, change);
        self.group.apply_change(&self.p, &g.ledger, &change).unwrap();
        change
    }
}

/// Does what `docs/client.md` asks of a host.
pub struct Bob<'a> {
    g: &'a Grown,
    pub log: LogId,
    pub dir: PathBuf,
    key: [u8; 32],
    client: Option<Client>,
}
impl Bob<'_> {
    pub fn client(&mut self) -> &mut Client {
        self.client.as_mut().unwrap()
    }
    pub fn open(&mut self) -> Result<Client, Error> {
        drop(self.client.take());
        Client::open(&self.dir, self.key, self.g.member.id.clone(), self.log.clone())
    }
    pub fn reopen(&mut self) {
        self.client = Some(self.open().unwrap());
    }
    pub fn queue(&mut self, text: &[u8]) -> Result<RequestId, Error> {
        let g = self.g;
        self.client().queue(&people(g).1, now(g), text)
    }
    pub fn consume(&mut self) -> Result<Option<String>, Error> {
        let g = self.g;
        self.client().consume(|p, group, e| {
            Ok(match e.kind {
                _ if e.device == g.member.id => "echo".to_owned(),
                Kind::Note => String::from_utf8(group.read(p, &g.ledger, e)?).unwrap(),
                Kind::Change => {
                    group.apply_change(p, &g.ledger, e)?;
                    "change".to_owned()
                }
                other => other.as_str().to_owned(),
            })
        })
    }
    /// Read the log to its end, one page at a time.
    pub fn read(&mut self, link: &Link) -> (Progress, Vec<String>) {
        let mut all = vec![];
        loop {
            let progress = self.client().pull(link).unwrap();
            while let Some(one) = self.consume().unwrap() {
                all.push(one);
            }
            if progress != Progress::More {
                return (progress, all);
            }
        }
    }
}
pub fn both(g: &Grown) -> (Alice<'_>, Bob<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(g);
    let (dir, key, at) = (root(), AwsLc.random_array().unwrap(), chain.position());
    let client = Client::create(&dir, key, g.member.id.clone(), at, b, second).unwrap();
    let alice = Alice { g, log: log.clone(), chain, p: a, group: first, heard: vec![] };
    (alice, Bob { g, log, dir, key, client: Some(client) })
}
