//! More devices than two, and members without the client: they call `Group::settle` and
//! do what `docs/core.md` asks of a caller, nothing else.
#![allow(dead_code, reason = "each test file takes its part")]
use crate::common::{Grown, World, clock, code, kept, machine, person, request};
use crate::pair::now;
use agora_awslc::AwsLc;
use agora_client::Provider;
use agora_contract::{
    directory::Level,
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId, PersonId},
    relay::{Append, Chain, Entry, Grant, Kind, Position, Role},
};
use agora_core::{
    directory::{Ledger, Sight},
    frame::Author,
    group::{self, Group, Identity, Verdict},
    ids,
    keys::{Machine, Organisation, Pair as Keys, PersonDevice},
};
use openmls_traits::OpenMlsProvider;
use std::collections::BTreeMap;

/// Alice administers. She has an agent and a laptop, and Carol two devices. Another agent of
/// Alice, the helper, plays in few tests.
pub const NAMES: [&str; 6] = ["alice", "bob", "agent", "laptop", "carol", "tablet"];
pub const AGENT: usize = 2;
pub const LAPTOP: usize = 3;
pub const CAROL: usize = 4;
pub const TABLET: usize = 5;
pub const HELPER: usize = 6;

pub struct Crowd {
    pub g: Grown,
    pub laptop: PersonDevice,
    pub carol: PersonDevice,
    pub carol_person: PersonId,
    pub tablet: PersonDevice,
    pub helper: Machine,
}
impl Crowd {
    pub fn new() -> Self {
        let organisation = Organisation(Keys::generate(&AwsLc).unwrap());
        let one = || person(Level::Separate);
        let (admin, member, laptop, carol, tablet) = (one(), one(), one(), one(), one());
        let (admin_code, member_code, carol_code) = (code(), code(), code());
        let (agent, helper) = (ids::agent(&AwsLc).unwrap(), machine());
        let machine = machine();
        let draw = || ids::person(&AwsLc).unwrap();
        let (admin_person, member_person, carol_person) = (draw(), draw(), draw());
        let six = [&admin.id, &member.id, &machine.id, &laptop.id, &carol.id, &tablet.id];
        let all = six.into_iter().chain([&helper.id]).cloned().collect::<Vec<_>>();
        let world = World::new(&all);
        let of = admin.id.clone();
        let log = world.directory(&of).unwrap();
        let mut l = Ledger::new(organisation.0.key.fingerprint(), log.clone());
        kept(l.start(&AwsLc, &of, &organisation, vec![]), &world, &mut l, &of);
        for (who, own, code) in [
            (&admin_person, &admin, &admin_code),
            (&member_person, &member, &member_code),
            (&carol_person, &carol, &carol_code),
        ] {
            kept(l.enrol(&AwsLc, &of, &organisation, who, own, code), &world, &mut l, &of);
        }
        let line = l.add_machine(&AwsLc, &of, &admin, &admin_person, &agent, &machine);
        kept(line, &world, &mut l, &of);
        for (by, who, own) in [(&admin, &admin_person, &laptop), (&carol, &carol_person, &tablet)] {
            kept(l.add_device(&AwsLc, &of, by, who, own, None), &world, &mut l, &of);
        }
        let other = ids::agent(&AwsLc).unwrap();
        let line = l.add_machine(&AwsLc, &of, &admin, &admin_person, &other, &helper);
        kept(line, &world, &mut l, &of);
        let ledger = l;
        let g = Grown {
            world,
            organisation,
            log,
            admin,
            admin_person,
            admin_code,
            member,
            member_person,
            member_code,
            agent,
            machine,
            ledger,
        };
        Self { g, laptop, carol, carol_person, tablet, helper }
    }
    pub fn id(&self, who: usize) -> Identity<'_> {
        let g = &self.g;
        let (device, pair) = match who {
            0 => (&g.admin.id, &g.admin.key),
            1 => (&g.member.id, &g.member.key),
            AGENT => (&g.machine.id, &g.machine.key),
            LAPTOP => (&self.laptop.id, &self.laptop.key),
            CAROL => (&self.carol.id, &self.carol.key),
            HELPER => (&self.helper.id, &self.helper.key),
            _ => (&self.tablet.id, &self.tablet.key),
        };
        Identity { device, pair }
    }
    /// Lets every account read this log, and write to it.
    pub fn open(&self, log: &LogId) {
        let body = serde_json::to_vec(&Grant { role: Role::Member }).unwrap();
        for account in AGENT..NAMES.len() {
            let path = format!("/v0/logs/{log}/access/account-{account}");
            let answer = self.g.world.send(&self.g.admin.id, "PUT", &path, Some(&body)).unwrap();
            assert_eq!(answer.status, 204);
        }
    }
}

/// What a device makes of one entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Judged {
    Counts(Option<String>),
    Worthless(String),
    Stops(String),
}
impl Judged {
    /// The same for two members, whatever the reason.
    pub fn class(&self) -> u8 {
        match self {
            Self::Counts(_) => 0,
            Self::Worthless(_) => 1,
            Self::Stops(_) => 2,
        }
    }
}

pub struct Invitation<'a> {
    to: Identity<'a>,
    p: Provider,
    pub change: Vec<u8>,
    welcome: Vec<u8>,
}
pub struct Member<'a> {
    pub g: &'a Grown,
    pub id: Identity<'a>,
    pub ledger: Ledger,
    pub log: LogId,
    pub chain: Chain,
    pub p: Provider,
    pub group: Group,
    /// The digest of the log at each entry read.
    pub at: BTreeMap<u64, Position>,
}
fn copy(p: &Provider) -> Provider {
    let q = Provider::default();
    let all = p.storage().values.read().unwrap().clone();
    q.storage().values.write().unwrap().extend(all);
    q
}
impl<'a> Member<'a> {
    pub fn new(
        g: &'a Grown,
        id: Identity<'a>,
        ledger: &Ledger,
        log: &LogId,
        at: Position,
        (p, group): (Provider, Group),
    ) -> Self {
        let (ledger, log, chain) = (ledger.clone(), log.clone(), Chain::resume(at));
        Self { g, id, ledger, log, chain, p, group, at: BTreeMap::new() }
    }
    /// Reads the directory to its end.
    pub fn directory(&mut self) {
        let after = self.ledger.position().number.get();
        for e in self.g.world.page(self.id.device, &self.g.log, after).unwrap() {
            _ = self.ledger.read(&e, &AwsLc);
        }
    }
    fn judge(&mut self, e: &Entry) -> Result<Option<String>, group::Error> {
        if e.device == *self.id.device && e.kind == Kind::Note {
            return self.group.check_note(e).map(|()| None);
        }
        let text = self.group.settle(&self.p, &self.ledger, e)?;
        Ok(text.map(|text| String::from_utf8(text).unwrap()))
    }
    /// A refusal leaves the group as it was.
    fn attempt(&mut self, e: &Entry) -> Result<Option<String>, group::Error> {
        let (before, saved) = (copy(&self.p), self.group.save());
        let judged = self.judge(e);
        if judged.is_err() {
            self.p = before;
            self.group = Group::restore(&self.p, &self.log, saved).unwrap();
        }
        judged
    }
    pub fn settle(&mut self, e: &Entry) -> Judged {
        let mut judged = self.attempt(e);
        if let Err(group::Error::Directory(Sight::Ahead)) = judged {
            self.directory();
            judged = self.attempt(e);
        }
        let why = match judged {
            Ok(text) => {
                self.pass(e);
                return Judged::Counts(text);
            }
            Err(why) => why,
        };
        if why.verdict(e.kind) != Verdict::Worthless {
            return Judged::Stops(format!("{why:?}"));
        }
        if self.group.prepared(e) {
            self.group.drop_change(&self.p).unwrap();
        }
        self.pass(e);
        Judged::Worthless(format!("{why:?}"))
    }
    /// Takes the place of an entry without judging it.
    pub fn pass(&mut self, e: &Entry) {
        let at = self.chain.read(e).unwrap();
        self.at.insert(e.number.get(), at);
    }
    /// Reads the log to its end, unless an entry stops this device.
    pub fn read(&mut self) -> Vec<(u64, Judged)> {
        let mut all = vec![];
        let after = self.chain.position().number.get();
        for e in self.g.world.page(self.id.device, &self.log, after).unwrap() {
            all.push((e.number.get(), self.settle(&e)));
            if matches!(all.last(), Some((_, Judged::Stops(_)))) {
                break;
            }
        }
        all
    }
    /// The last of them.
    pub fn last(&mut self) -> Judged {
        self.read().pop().unwrap().1
    }
    pub fn sign(&self, detail: Detail, content: Vec<u8>) -> Append {
        self.sign_at(Grown::point(&self.ledger), detail, content)
    }
    pub fn sign_at(&self, directory: Point, detail: Detail, content: Vec<u8>) -> Append {
        let (request, cites) = (request(), self.chain.position());
        let env = Envelope { log: &self.log, device: self.id.device, request: &request, cites };
        let author = Author { device: self.id.device, key: &self.id.pair.seed };
        author.sign(&AwsLc, env, &Header { directory, detail }, content).unwrap()
    }
    pub fn post(&self, append: &Append) -> Entry {
        self.g.world.post(self.id.device, &self.log, append).unwrap()
    }
    /// Announces the last line of the directory, which revokes.
    pub fn announce(&mut self) {
        self.directory();
        let statement = Grown::point(&self.ledger).number;
        self.post(&self.sign(Detail::Revocation { statement }, vec![]));
        assert_eq!(self.last(), Judged::Counts(None));
    }
    pub fn try_invite(&mut self, to: Identity<'a>) -> Result<Invitation<'a>, group::Error> {
        let p = Provider::default();
        let (package, at) = (to.package(&p, clock(), false).unwrap(), now(&self.ledger));
        let (change, welcome) =
            self.group.invite(&self.p, &self.id, at, &[(to.device, &package)])?;
        Ok(Invitation { to, p, change, welcome })
    }
    /// Sends the welcome of a change that was read, and lets the newcomer in.
    pub fn welcome(
        &mut self,
        invited: Invitation<'a>,
        change: &Entry,
        ledger: &Ledger,
    ) -> Result<Member<'a>, group::Error> {
        let Invitation { to, p, welcome, .. } = invited;
        let at = self.at[&change.number.get()];
        let point = Point { number: change.number, digest: at.digest };
        let detail = Detail::Welcome { to: vec![to.device.clone()], change: point };
        let welcome = self.post(&self.sign(detail, welcome));
        let group = to.join(&p, &self.log, ledger, change, at, &welcome)?;
        Ok(Member::new(self.g, to, ledger, &self.log, at, (p, group)))
    }
    /// The whole way in, without any delay.
    pub fn let_in(&mut self, to: Identity<'a>) -> Member<'a> {
        let invited = self.try_invite(to).unwrap();
        let change = self.post(&self.sign(Detail::Change, invited.change.clone()));
        assert_eq!(self.last(), Judged::Counts(None));
        self.welcome(invited, &change, &self.ledger.clone()).unwrap()
    }
    pub fn remove(&mut self, target: &DeviceId) {
        let at = now(&self.ledger);
        let change = self.group.remove(&self.p, &self.id, at, target).unwrap();
        self.post(&self.sign(Detail::Change, change));
        assert_eq!(self.last(), Judged::Counts(None));
    }
    pub fn try_say(&mut self, text: &str) -> Result<Append, group::Error> {
        let (request, cites) = (request(), self.chain.position());
        let env = Envelope { log: &self.log, device: self.id.device, request: &request, cites };
        self.group.write(&self.p, &self.id, now(&self.ledger), env, text.as_bytes())
    }
    pub fn say(&mut self, text: &str) {
        let note = self.try_say(text).unwrap();
        self.post(&note);
    }
}
