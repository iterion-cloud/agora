//! Two devices with the client: one invites, the other comes in by itself.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Arrival, Arrivals, Error, Look};
use agora_contract::{
    frame::{Detail, Point},
    ids::{DeviceId, LogId, RequestId},
    relay::{Append, Chain, Code, Page, Progress, Slot, Take, Taken},
};
use agora_core::{
    directory::{Ledger, Sight},
    group::{self, Identity},
};
use common::{Grown, clock, request};
use crowd::{AGENT, CAROL, Crowd, LAPTOP, Member};
use openmls_traits::random::OpenMlsRand;
use pair::{
    Host, Link, Pair, another_directory, longer, now, only_group, pair, post, revoke, root, turned,
};
use std::{fs, path::PathBuf};

/// Alice administers, without the client. Bob has it, and lets others in.
fn start(crowd: &Crowd) -> (Member<'_>, Host<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(&crowd.g);
    let (g, at) = (&crowd.g, chain.position());
    let host = pair::host(g, crowd.id(1), log.clone(), &chain, b, second);
    (Member::new(g, crowd.id(0), &g.ledger, &log, at, (a, first)), host)
}

struct Guest<'a> {
    g: &'a Grown,
    id: Identity<'a>,
    ledger: Ledger,
    link: Link<'a>,
    log: LogId,
    /// Of its arrivals, then of the channel.
    dirs: [PathBuf; 2],
    key: [u8; 32],
    arrivals: Option<Arrivals>,
}
impl<'a> Guest<'a> {
    fn new(crowd: &'a Crowd, who: usize, log: &LogId) -> Self {
        let (g, id, dirs) = (&crowd.g, crowd.id(who), [root(), root()]);
        let key = AwsLc.random_array().unwrap();
        let arrivals = Arrivals::create(&dirs[0], key, id.device.clone()).unwrap();
        let (ledger, link) = (g.ledger.clone(), Link::new(g, id.device));
        let mut guest =
            Self { g, ledger, link, log: log.clone(), dirs, key, arrivals: Some(arrivals), id };
        guest.publish();
        guest
    }
    fn arrivals(&mut self) -> &mut Arrivals {
        self.arrivals.as_mut().unwrap()
    }
    fn publish(&mut self) {
        self.arrivals.as_mut().unwrap().publish(&self.link, &self.id, clock()).unwrap();
    }
    fn reopen(&mut self) {
        self.arrivals = None;
        self.arrivals =
            Some(Arrivals::open(&self.dirs[0], self.key, self.id.device.clone()).unwrap());
    }
    fn knock(&mut self) -> Result<Arrival, Error> {
        let arrivals = self.arrivals.as_mut().unwrap();
        arrivals.enter(&self.link, &self.id, &self.ledger, &self.log, &self.dirs[1], self.key)
    }
    fn look(&mut self) -> Look {
        self.arrivals.as_mut().unwrap().look(&self.link, &self.ledger, &self.log).unwrap()
    }
    /// The request to come in, signed anew once the log shows the one before.
    fn ask(&mut self) -> RequestId {
        let at = now(&self.ledger);
        self.arrivals.as_mut().unwrap().ask(&self.id, at, &self.log).unwrap()
    }
    /// Comes in, whatever the number of pages.
    fn enter(&mut self) -> Host<'a> {
        for _ in 0..9 {
            match self.knock().unwrap() {
                Arrival::Waits(Progress::More) => (),
                Arrival::In { client, .. } => return self.host(*client),
                other => panic!("{}", tell(&other)),
            }
        }
        panic!("no end");
    }
    fn host(&self, client: agora_client::Client) -> Host<'a> {
        let id = Identity { device: self.id.device, pair: self.id.pair };
        let place = (self.dirs[1].clone(), self.key);
        pair::guest(self.g, (id, self.ledger.clone()), self.log.clone(), place, client)
    }
}
/// Neither the time of an entry nor its place is signed.
fn dated(page: &mut Page) {
    for slot in &mut page.entries {
        let Slot::Entry(entry) = slot else { unreachable!() };
        entry.time = 1u8.into();
    }
}
fn tell(arrival: &Arrival) -> String {
    match arrival {
        Arrival::Waits(progress) => format!("waits {progress:?}"),
        Arrival::Unjudged { number, why, .. } => format!("unjudged {} {why:?}", number.get()),
        Arrival::Refused { why, .. } => format!("refused {why:?}"),
        Arrival::In { .. } => "in".to_owned(),
    }
}
fn take(g: &Grown, device: &DeviceId) -> Taken {
    let take = Take { request: request(), device: device.clone() };
    let body = serde_json::to_vec(&take).unwrap();
    let answer = g.world.send(&g.admin.id, "POST", "/v0/key-packages/take", Some(&body)).unwrap();
    serde_json::from_slice(&answer.body).unwrap()
}
/// A host lets a device in, up to the welcome in the log.
fn let_in(bob: &mut Host, link: &Link, to: &DeviceId) {
    bob.take(link, to).unwrap();
    bob.invite(std::slice::from_ref(to)).unwrap();
    bob.flush(link);
    bob.read(link);
    bob.welcome().unwrap().unwrap();
    bob.flush(link);
    bob.read(link);
}

#[test]
fn two_devices_meet_and_write_to_each_other() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    // Not on the access list yet.
    let shut = agent.knock();
    assert!(matches!(shut, Err(Error::Refused(why)) if why.error_code == Code::UnknownLog));
    bob.queue(b"before").unwrap();
    bob.flush(&link);
    bob.read(&link);
    let_in(&mut bob, &link, agent.id.device);
    bob.queue(b"hello").unwrap();
    bob.flush(&link);
    let mut inside = agent.enter();
    let by = Some(crowd.g.member.id.clone());
    assert_eq!(inside.client().let_in_by().unwrap(), by);
    inside.reopen();
    assert_eq!(inside.client().let_in_by().unwrap(), by);
    inside.client().know_who_let_in().unwrap();
    inside.reopen();
    assert_eq!(inside.client().let_in_by().unwrap(), None);
    // The rest of the log comes first.
    assert!(matches!(inside.queue(b"early"), Err(Error::Pending)));
    assert_eq!(inside.read(&agent.link).1, ["welcome", "hello"]);
    inside.queue(b"hello, Bob").unwrap();
    inside.flush(&agent.link);
    inside.reopen();
    inside.read(&agent.link);
    assert_eq!(bob.read(&link).1, ["sent", "hello, Bob"]);
    // Nothing is left for it at the door.
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
}

#[test]
fn a_request_to_come_in_leaves_until_the_log_shows_it() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    crowd.open(&bob.log);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let first = agent.ask();
    // Not before the end of the log is sure: it could have the request, or a welcome.
    let posts = agent.link.posts.get();
    agent.link.twist(dated);
    assert_eq!(tell(&agent.knock().unwrap()), "waits More");
    assert_eq!(agent.link.posts.get(), posts);
    agent.link.lose.set(true);
    assert!(matches!(agent.knock(), Err(Error::Transport)));
    agent.reopen();
    assert_eq!(agent.ask(), first);
    let posts = agent.link.posts.get();
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
    assert_eq!(agent.link.posts.get(), posts);
    assert_eq!(bob.read(&link).1, ["join"]);
    assert_eq!(bob.asking(), std::slice::from_ref(agent.id.device));
    let_in(&mut bob, &link, agent.id.device);
    assert!(bob.asking().is_empty());
    agent.enter();
    assert_ne!(agent.ask(), first);
}

/// A host looks everywhere, and makes a place for a channel only in front of a welcome.
#[test]
fn a_look_needs_no_place_and_sends_nothing() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    crowd.open(&bob.log);
    let (log, link) = (bob.log.clone(), Link::new(&crowd.g, &crowd.g.member.id));
    let mut agent = Guest::new(&crowd, AGENT, &log);
    let last = || crowd.g.world.page(&crowd.g.admin.id, &log, 0).unwrap().len() as u64;
    let end = Look::Nothing(Progress::CaughtUp);
    let (first, posts) = (agent.ask(), agent.link.posts.get());
    assert_eq!((agent.look(), agent.arrivals().looked(&log).get()), (end, last()));
    // Only `keep` writes that down.
    agent.reopen();
    assert_eq!((agent.arrivals().looked(&log).get(), agent.look()), (0, end));
    agent.arrivals().keep().unwrap();
    agent.reopen();
    assert_eq!(agent.arrivals().looked(&log).get(), last());
    assert_eq!(agent.link.posts.get(), posts);
    // It sees the request that `enter` sent.
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
    assert_eq!((agent.link.posts.get(), agent.ask()), (posts + 1, first.clone()));
    assert_eq!(agent.look(), end);
    agent.reopen();
    assert_ne!(agent.ask(), first);
    bob.read(&link);
    let_in(&mut bob, &link, agent.id.device);
    assert_eq!([agent.look(), agent.look()], [Look::Welcome; 2]);
    assert!(!agent.dirs[1].join("state").exists());
    agent.enter();
}

/// The one who invites is in the group, and lies about the log.
#[test]
fn the_digest_that_a_welcome_gives_is_not_believed() {
    let crowd = Crowd::new();
    let (alice, _) = start(&crowd);
    crowd.open(&alice.log);
    let mut agent = Guest::new(&crowd, AGENT, &alice.log);
    let directory = Grown::point(&crowd.g.ledger);
    // Before that change, and after what follows it.
    for at in [Chain::start(&alice.log).position(), alice.chain.position()] {
        let change = Point { number: common::at(1), digest: at.digest };
        let detail = Detail::Welcome { to: vec![agent.id.device.clone()], change };
        alice.post(&alice.sign_at(directory, detail, vec![0, 1, 0, 3]));
        assert_eq!(tell(&agent.knock().unwrap()), "refused Invitation");
    }
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
}

/// A relay can hand the same package out twice.
#[test]
fn a_package_that_let_its_device_in_opens_nothing_more() {
    let crowd = Crowd::new();
    let (mut alice, _) = turned(&crowd.g);
    let link = Link::new(&crowd.g, &crowd.g.admin.id);
    let mut carol = Guest::new(&crowd, CAROL, &alice.log);
    let given = take(&crowd.g, carol.id.device);
    assert!(!given.last_resort);
    let given = serde_json::to_string(&given).unwrap();
    link.answer(200, &given);
    let_in(&mut alice, &link, carol.id.device);
    drop(carol.enter());
    alice.remove(carol.id.device).unwrap();
    alice.flush(&link);
    alice.read(&link);
    link.answer(200, &given);
    let_in(&mut alice, &link, carol.id.device);
    carol.dirs[1] = root();
    assert_eq!(tell(&carol.knock().unwrap()), "refused Mls(\"stage welcome\")");
}

/// The store of the channel is made, and that of the arrivals cannot be written.
#[test]
fn an_interrupted_arrival_goes_on() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    revoke(&crowd.g, &mut bob.ledger, &crowd.carol.id);
    let_in(&mut bob, &link, agent.id.device);
    // Its place before the welcome is written down first.
    assert!(tell(&agent.knock().unwrap()).starts_with("unjudged"));
    agent.ledger = crowd.g.reader(agent.id.device);
    let wall = agent.dirs[0].join("state.next");
    fs::create_dir(&wall).unwrap();
    assert!(matches!(agent.knock(), Err(Error::Io(_))));
    assert!(agent.dirs[1].join("state").exists());
    fs::remove_dir(&wall).unwrap();
    agent.reopen();
    let mut inside = agent.enter();
    inside.read(&agent.link);
    inside.queue(b"in").unwrap();
    inside.flush(&agent.link);
    assert_eq!(bob.read(&link).1, ["in"]);
}

/// The relay showed it a false directory, that goes on from the right one. The change that lets
/// it in cites no line of it.
#[test]
fn who_comes_in_goes_by_the_change_that_lets_it_in() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    let right = agent.ledger.clone();
    agent.ledger = longer(&crowd.g, &right);
    // The host may not have seen the first answer.
    drop(agent.enter());
    let mut inside = agent.enter();
    assert_eq!(inside.client().directory().unwrap(), Grown::point(&right));
    inside.ledger = right;
    inside.read(&agent.link);
    inside.queue(b"in").unwrap();
    inside.flush(&agent.link);
    assert_eq!(bob.read(&link).1, ["in"]);
}

/// The relay showed Carol a false directory, and she counted a revocation by it. Alice takes her
/// device out and lets it in again: it has the same name and the same keys.
#[test]
fn a_device_that_went_by_another_directory_comes_back() {
    let crowd = Crowd::new();
    let (mut alice, _) = turned(&crowd.g);
    let link = Link::new(&crowd.g, &crowd.g.admin.id);
    let mut carol = Guest::new(&crowd, CAROL, &alice.log);
    let_in(&mut alice, &link, carol.id.device);
    let mut inside = carol.enter();
    inside.read(&carol.link);
    let mut right = alice.ledger.clone();
    revoke(&crowd.g, &mut right, crowd.id(LAPTOP).device);
    let statement = Grown::point(&right).number;
    inside.ledger = another_directory(&crowd.g, &right);
    // Her own announcement, by another program of hers.
    let mut chain = Chain::resume(inside.client().position().unwrap());
    let what = (Detail::Revocation { statement }, vec![]);
    post(&crowd.g, &inside.ledger, &inside.id, &inside.log, &mut chain, what);
    assert_eq!(inside.read(&carol.link).1, ["revocation"]);
    // The others stop at it, and their owners go past it.
    alice.ledger = right.clone();
    alice.fetch(&link);
    let stopped = alice.consume();
    assert!(matches!(stopped, Err(Error::Stopped(group::Error::Directory(Sight::Another { .. })))));
    let false_one = alice.client().oldest().unwrap().unwrap().number;
    alice.client().skip(false_one).unwrap();

    inside.ledger = right.clone();
    let refused = inside.queue(b"no").map_err(only_group);
    assert!(matches!(refused, Err(group::Error::Directory(Sight::Another { .. }))), "{refused:?}");
    drop(inside);
    alice.remove(carol.id.device).unwrap();
    alice.flush(&link);
    alice.read(&link);
    let_in(&mut alice, &link, carol.id.device);
    carol.ledger = right;
    carol.dirs[1] = root();
    let mut inside = carol.enter();
    inside.read(&carol.link);
    inside.queue(b"back").unwrap();
    inside.flush(&carol.link);
    assert_eq!(alice.read(&link).1, ["back"]);
}

/// `enter` ended, and the host stopped before it wrote that down.
#[test]
fn a_host_that_stopped_as_its_device_came_in_finds_its_client() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    for _ in 0..3 {
        let found = agent.knock().unwrap();
        assert!(
            matches!(&found, Arrival::In { by, .. } if by == bob.id.device),
            "{}",
            tell(&found)
        );
        drop(found);
        agent.reopen();
    }
    // Another key does not open it: the host has to know.
    let key = std::mem::replace(&mut agent.key, [1; 32]);
    assert!(matches!(agent.knock(), Err(Error::Authentication)));
    agent.key = key;
    let mut inside = agent.enter();
    inside.read(&agent.link);
    inside.queue(b"in").unwrap();
    inside.flush(&agent.link);
    assert_eq!(bob.read(&link).1, ["in"]);
    // Once it has read on, it is no news any more.
    drop(inside);
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
}

/// The directory revoked the one who let it in, before the host knew that it was in.
#[test]
fn a_host_that_stopped_as_its_device_came_in_asks_the_directory_again() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    drop(agent.enter());
    revoke(&crowd.g, &mut agent.ledger, bob.id.device);
    agent.reopen();
    assert!(!agent.arrivals().refused(&bob.log));
    assert_eq!(tell(&agent.knock().unwrap()), "refused Revoked");
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
    assert!(agent.arrivals().refused(&bob.log));
}

/// A welcome that opens nothing, by the last entry that its author read.
fn false_welcome(by: &Member, directory: Point, to: &DeviceId) -> Append {
    let at = by.chain.position();
    let change = Point { number: common::at(at.number.get()), digest: at.digest };
    let detail = Detail::Welcome { to: vec![to.clone()], change };
    by.sign_at(directory, detail, vec![0, 1, 0, 3])
}

/// It needs an entry that the retention took. The relay is honest: whoever may write in the
/// log can post it.
#[test]
fn a_welcome_that_nobody_signed_closes_the_door_to_nobody() {
    let crowd = Crowd::new();
    let (alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let mut forged = false_welcome(&alice, Grown::point(&crowd.g.ledger), agent.id.device);
    let mut bytes = forged.payload.as_bytes().to_vec();
    *bytes.last_mut().unwrap() ^= 1;
    forged.payload = bytes.try_into().unwrap();
    alice.post(&forged);
    agent.link.emptied.set(alice.chain.position().number.get());
    let_in(&mut bob, &link, agent.id.device);
    let mut inside = agent.enter();
    inside.read(&agent.link);
    inside.queue(b"in").unwrap();
    inside.flush(&agent.link);
    assert_eq!(bob.read(&link).1, ["in"]);
}

/// The one who invites was away between the change and its welcome.
#[test]
fn a_welcome_whose_change_was_emptied_is_passed() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    agent.link.emptied.set(bob.client().position().unwrap().number.get() - 1);
    let log = bob.log.clone();
    assert!(!agent.arrivals().refused(&log));
    assert_eq!(tell(&agent.knock().unwrap()), "refused Invitation");
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
    // The host says so until another one lets it in.
    agent.reopen();
    assert!(agent.arrivals().refused(&log));
    alice.read();
    alice.remove(agent.id.device);
    bob.read(&link);
    let_in(&mut bob, &link, agent.id.device);
    agent.enter();
    assert!(!agent.arrivals().refused(&log));
}

/// The members refuse it at once, whatever it cites, and so does a newcomer.
#[test]
fn a_device_shut_out_makes_no_newcomer_wait() {
    let crowd = Crowd::new();
    let (mut alice, _) = start(&crowd);
    crowd.open(&alice.log);
    let mut laptop = alice.let_in(crowd.id(LAPTOP));
    laptop.read();
    let mut agent = Guest::new(&crowd, AGENT, &alice.log);
    let ahead = Point { number: common::at(999), ..Grown::point(&crowd.g.ledger) };
    laptop.post(&false_welcome(&laptop, ahead, agent.id.device));
    revoke(&crowd.g, &mut agent.ledger, laptop.id.device);
    assert_eq!(tell(&agent.knock().unwrap()), "refused Revoked");
}

/// A page that is false once does not make a device miss its welcome.
#[test]
fn one_false_page_keeps_nobody_out() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    agent.link.twist(|page| {
        // The welcome is left out, as if the log ended before it.
        page.entries.pop();
        page.last = page.entries.last().unwrap().number().into();
    });
    let first = tell(&agent.knock().unwrap());
    assert!(first.starts_with("waits"), "{first}");
    agent.link.twist(dated);
    let mut inside = agent.enter();
    inside.read(&agent.link);
    inside.queue(b"in").unwrap();
    inside.flush(&agent.link);
    assert_eq!(bob.read(&link).1, ["in"]);
}

/// Nor does any other page, up to the change itself and what comes just before it.
#[test]
fn no_page_is_believed_at_its_first_word() {
    for pages in 0.. {
        let crowd = Crowd::new();
        let (mut alice, mut bob) = start(&crowd);
        let link = Link::new(&crowd.g, &crowd.g.member.id);
        let mut agent = Guest::new(&crowd, AGENT, &bob.log);
        bob.take(&link, agent.id.device).unwrap();
        bob.invite(std::slice::from_ref(agent.id.device)).unwrap();
        // His change does not cite it.
        alice.say("between");
        alice.last();
        bob.flush(&link);
        bob.read(&link);
        bob.welcome().unwrap().unwrap();
        bob.flush(&link);
        agent.link.twist_after(pages, dated);
        let mut inside = agent.enter();
        inside.read(&agent.link);
        inside.queue(b"in").unwrap();
        inside.flush(&agent.link);
        assert_eq!(bob.read(&link).1, ["welcome", "in"], "{pages}");
        if !agent.link.twisted() {
            assert!(pages > 5, "{pages}");
            break;
        }
    }
}

#[test]
fn a_welcome_that_lets_nobody_in_is_passed() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    // This device lost its packages since they were taken.
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    let_in(&mut bob, &link, agent.id.device);
    agent.dirs[0] = root();
    let (dir, key) = (&agent.dirs[0], agent.key);
    agent.arrivals = Some(Arrivals::create(dir, key, agent.id.device.clone()).unwrap());
    assert_eq!(tell(&agent.knock().unwrap()), "refused Mls(\"stage welcome\")");
    assert_eq!(tell(&agent.knock().unwrap()), "waits CaughtUp");
    assert!(agent.arrivals().refused(&bob.log));
    // The directory revoked the one who invites.
    let mut carol = Guest::new(&crowd, CAROL, &bob.log);
    let_in(&mut bob, &link, carol.id.device);
    revoke(&crowd.g, &mut carol.ledger, &crowd.g.member.id);
    assert_eq!(tell(&carol.knock().unwrap()), "refused Revoked");
    assert!(!carol.dirs[1].join("state").exists() && carol.arrivals().refused(&bob.log));
}

/// The one who invites had read more of the directory.
#[test]
fn a_welcome_ahead_of_the_directory_waits() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut agent = Guest::new(&crowd, AGENT, &bob.log);
    revoke(&crowd.g, &mut bob.ledger, &crowd.carol.id);
    let_in(&mut bob, &link, agent.id.device);
    let ahead = agent.knock().unwrap();
    let Arrival::Unjudged { number, by, why } = ahead else { panic!("{}", tell(&ahead)) };
    assert_eq!((by, why), (bob.id.device.clone(), group::Error::Directory(Sight::Ahead)));
    let log = agent.log.clone();
    let next = common::at(number.get() + 1);
    assert!(matches!(agent.arrivals().skip(&log, next), Err(Error::NotWaiting)));
    agent.reopen();
    let known = agent.ledger.clone();
    agent.ledger = crowd.g.reader(agent.id.device);
    agent.enter();
    // An owner who gives up instead loses that welcome.
    let mut other = Guest::new(&crowd, AGENT, &bob.log);
    other.ledger = known;
    assert!(tell(&other.knock().unwrap()).starts_with("unjudged"));
    other.arrivals().skip(&log, number).unwrap();
    assert_eq!(tell(&other.knock().unwrap()), "waits CaughtUp");
}

/// The package of last resort stays, and still opens the welcome of the first time.
#[test]
fn a_device_that_was_removed_comes_back_by_the_new_welcome() {
    let crowd = Crowd::new();
    let (mut alice, _) = turned(&crowd.g);
    let link = Link::new(&crowd.g, &crowd.g.admin.id);
    let mut carol = Guest::new(&crowd, CAROL, &alice.log);
    // Only the package of last resort is left.
    while !take(&crowd.g, carol.id.device).last_resort {}
    let_in(&mut alice, &link, carol.id.device);
    let mut inside = carol.enter();
    inside.read(&carol.link);
    inside.queue(b"first").unwrap();
    inside.flush(&carol.link);
    alice.read(&link);
    alice.remove(carol.id.device).unwrap();
    alice.flush(&link);
    alice.read(&link);
    let_in(&mut alice, &link, carol.id.device);
    // A store serves once.
    drop(inside);
    assert!(matches!(carol.knock(), Err(Error::Exists)));
    carol.dirs[1] = root();
    let mut inside = carol.enter();
    inside.read(&carol.link);
    inside.queue(b"second").unwrap();
    inside.flush(&carol.link);
    assert_eq!(alice.read(&link).1, ["second"]);
}
