//! A host lets others in. They have no client here: they read the log and join by hand.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Error, Provider};
use agora_contract::{
    frame::{Detail, Envelope, Frame, Header},
    ids::{DeviceId, LogId},
    policy::Class,
    relay::{
        Access, Chain, Code, Entry, Grant, KeyPackage, Kind, Publish, Role, Slot, Stock, Taken,
    },
};
use agora_core::{
    directory::Sight,
    frame::Author,
    group::{self, Group, Identity},
};
use common::{Grown, clock, request};
use crowd::{AGENT, CAROL, Crowd, LAPTOP, Member};
use pair::{Host, Link, Pair, declined, longer, made, only_group, pair, revoke};
use std::sync::atomic::Ordering::Relaxed;

/// Alice administers, without the client. Bob has it. Nobody else can read the log.
fn start(crowd: &Crowd) -> (Member<'_>, Host<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(&crowd.g);
    let (g, at) = (&crowd.g, chain.position());
    let host = pair::host(g, crowd.id(1), log.clone(), &chain, b, second);
    (Member::new(g, crowd.id(0), &g.ledger, &log, at, (a, first)), host)
}

struct Newcomer<'a> {
    g: &'a Grown,
    id: Identity<'a>,
    p: Provider,
}
impl<'a> Newcomer<'a> {
    fn new(crowd: &'a Crowd, who: usize) -> Self {
        Self { g: &crowd.g, id: crowd.id(who), p: Provider::default() }
    }
    fn package(&self) -> KeyPackage {
        let package = self.id.package(&self.p, clock(), false).unwrap().try_into().unwrap();
        KeyPackage { package, expires: (clock() + 3600).try_into().unwrap(), last_resort: false }
    }
    fn publish(&self) -> &Self {
        let body = serde_json::to_vec(&Publish { packages: vec![self.package()] }).unwrap();
        let path = "/v0/key-packages";
        let answer = self.g.world.send(self.id.device, "POST", path, Some(&body)).unwrap();
        assert_eq!(answer.status, 200);
        self
    }
    /// How many of its packages the relay still has.
    fn left(&self) -> u64 {
        let answer = self.g.world.send(self.id.device, "GET", "/v0/key-packages", None).unwrap();
        serde_json::from_slice::<Stock>(&answer.body).unwrap().available.get()
    }
    /// Join by the last welcome of the log that names this device, then read what follows.
    fn enter(&self, log: &LogId) -> Result<Vec<Vec<u8>>, group::Error> {
        let (mut chain, mut way) = (Chain::start(log), None);
        let (mut changes, mut group) = (vec![], None::<Group>);
        let entries = self.g.world.page(self.id.device, log, 0).unwrap();
        for entry in &entries {
            let at = chain.read(entry).unwrap();
            changes.push((entry, at));
            if let Ok(Frame {
                header: Header { detail: Detail::Welcome { to, change }, .. }, ..
            }) = Frame::read(log, entry)
                && to.contains(self.id.device)
            {
                let (change, at) = changes[change.number.get() as usize - 1];
                way = Some((change, at, entry));
            }
        }
        let (change, at, welcome): (&Entry, _, &Entry) = way.expect("a welcome");
        let ledger = self.g.reader(self.id.device);
        let group = group.insert(self.id.join(&self.p, log, &ledger, change, at, welcome)?);
        let after = entries.iter().filter(|entry| entry.number > welcome.number);
        after.map(|note| group.read(&self.p, &ledger, note)).collect()
    }
}
fn role(g: &Grown, log: &LogId, account: &str) -> Option<Role> {
    let path = format!("/v0/logs/{log}/access");
    let answer = g.world.send(&g.admin.id, "GET", &path, None).unwrap();
    let access: Access = serde_json::from_slice(&answer.body).unwrap();
    access.accounts.iter().find(|place| place.account.as_str() == account).map(|place| place.role)
}
fn restart(host: &mut Host, link: &Link) {
    host.reopen();
    host.read(link);
}

/// Its log is empty: nothing can be cited yet.
#[test]
fn the_first_change_of_a_channel_can_be_an_invitation() {
    let crowd = Crowd::new();
    let g = &crowd.g;
    let (log, chain, p, group) = made(g, Class::Internal);
    let mut alice = pair::host(g, crowd.id(0), log.clone(), &chain, p, group);
    let link = Link::new(g, &g.admin.id);
    let carol = Newcomer::new(&crowd, CAROL);
    let to = [carol.publish().id.device.clone()];
    alice.read(&link);
    alice.take(&link, &to[0]).unwrap();
    alice.invite(&to).unwrap();
    alice.flush(&link);
    assert_eq!(alice.read(&link).1, ["change"]);
    assert!(alice.client().owes_welcome().unwrap());
    alice.welcome().unwrap().unwrap();
    alice.queue(b"hello").unwrap();
    alice.flush(&link);
    assert!(alice.client().owes_welcome().unwrap());
    alice.read(&link);
    assert!(!alice.client().owes_welcome().unwrap());
    assert_eq!(carol.enter(&log).unwrap(), [b"hello"]);
}

/// It would open every note since the change that let it in.
#[test]
fn no_welcome_leaves_for_a_device_that_is_out() {
    for out in ["revoked", "removed"] {
        let crowd = Crowd::new();
        let (mut alice, mut bob) = start(&crowd);
        let link = Link::new(&crowd.g, &crowd.g.member.id);
        let (agent, carol) = (Newcomer::new(&crowd, AGENT), Newcomer::new(&crowd, CAROL));
        let both = [agent.id.device.clone(), carol.id.device.clone()];
        for newcomer in [&agent, &carol] {
            bob.take(&link, newcomer.publish().id.device).unwrap();
        }
        bob.invite(&both).unwrap();
        bob.flush(&link);
        bob.read(&link);
        // It is signed first, and the rest comes before it leaves.
        let welcome = bob.welcome().unwrap().unwrap();
        alice.read();
        let posts = link.posts.get();
        if out == "revoked" {
            revoke(&crowd.g, &mut bob.ledger, &both[0]);
        } else {
            alice.remove(&both[0]);
            // It has waited here for the network, and this device has read nothing since.
            assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
            bob.read(&link);
        }
        for _ in 0..2 {
            let held = bob.flush_one(&link);
            let is_held = matches!(&held, Err(Error::Unwelcome(request)) if *request == welcome);
            assert!(is_held, "{out}: {held:?}");
        }
        assert_eq!(link.posts.get(), posts);
        // The log may have it, from before.
        assert!(matches!(bob.client().withdraw(&welcome), Err(Error::Pending)));
        bob.read(&link);
        bob.client().withdraw(&welcome).unwrap();
        assert_eq!(bob.welcome().unwrap(), None);
        // Nothing of that invitation is in the way of the next one.
        assert!(matches!(bob.invite(&both), Err(Error::NotTaken(device)) if device == both[0]));
        // Those that are still there read nothing, and are to be taken out.
        bob.reopen();
        let mute = bob.client().unwelcomed().unwrap();
        assert_eq!(mute.contains(&both[0]), out == "revoked");
        assert!(mute.contains(&both[1]));
        if out == "removed" {
            // Bob may not do it here, and an administrator does.
            alice.read();
            alice.remove(&both[1]);
            bob.read(&link);
            assert!(bob.client().unwelcomed().unwrap().is_empty());
        }
    }
}

/// The others may write all the time.
#[test]
fn a_note_of_the_others_holds_no_welcome_back() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let carol = Newcomer::new(&crowd, CAROL);
    let to = [carol.publish().id.device.clone()];
    bob.take(&link, &to[0]).unwrap();
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.welcome().unwrap().unwrap();
    alice.read();
    alice.say("hello");
    assert!(bob.flush_one(&link).unwrap().is_some());
    carol.enter(&bob.log).unwrap();
}

/// It may take one of its devices out, and so may what the relay does not show.
#[test]
fn no_welcome_leaves_before_a_revocation_is_read() {
    let owing = |crowd: &Crowd, then: &dyn Fn(&mut Member, &Link)| {
        let (mut alice, mut bob) = start(crowd);
        let link = Link::new(&crowd.g, &crowd.g.member.id);
        let carol = Newcomer::new(crowd, CAROL);
        let to = [carol.publish().id.device.clone()];
        bob.take(&link, &to[0]).unwrap();
        bob.invite(&to).unwrap();
        bob.flush(&link);
        bob.read(&link);
        bob.welcome().unwrap().unwrap();
        alice.read();
        then(&mut alice, &link);
        let held = bob.flush_one(&link);
        bob.read(&link);
        bob.flush(&link);
        held
    };
    let crowd = Crowd::new();
    let held = owing(&crowd, &|alice, _| {
        revoke(&crowd.g, &mut alice.ledger, crowd.id(LAPTOP).device);
        alice.announce();
    });
    assert!(matches!(held, Err(Error::Pending)), "revoked: {held:?}");
    let crowd = Crowd::new();
    let held = owing(&crowd, &|alice, link| {
        alice.say("hello");
        link.twist(|page| page.entries.clear());
    });
    assert!(matches!(held, Err(Error::Pending)), "short: {held:?}");
    let held = owing(&crowd, &|alice, link| {
        alice.say("hello");
        link.twist(|page| {
            for slot in &mut page.entries {
                *slot = Slot::Emptied(slot.number());
            }
        });
    });
    assert!(matches!(held, Err(Error::Pending)), "emptied: {held:?}");
}

/// The relay said how far the log goes when it took a note. Then a server that lags does not have
/// all of it.
#[test]
fn no_welcome_leaves_before_all_that_the_relay_told_is_read() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let carol = Newcomer::new(&crowd, CAROL);
    let to = [carol.publish().id.device.clone()];
    bob.take(&link, &to[0]).unwrap();
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.queue(b"hello").unwrap();
    bob.welcome().unwrap().unwrap();
    alice.read();
    revoke(&crowd.g, &mut alice.ledger, crowd.id(LAPTOP).device);
    alice.announce();
    assert!(bob.flush_one(&link).unwrap().is_some());
    let settled = bob.client().position().unwrap().number;
    link.twist(move |page| {
        page.entries.clear();
        page.last = settled;
    });
    let held = bob.flush_one(&link);
    assert!(matches!(held, Err(Error::Pending)), "{held:?}");
    assert!(link.twisted());
}

/// Once the change is in the log, its welcome could leave for none of them, and a plain member
/// cannot take the others out again.
#[test]
fn no_change_leaves_for_a_device_that_the_directory_revokes() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let (agent, carol) = (Newcomer::new(&crowd, AGENT), Newcomer::new(&crowd, CAROL));
    let both = [agent.id.device.clone(), carol.id.device.clone()];
    for newcomer in [&agent, &carol] {
        bob.take(&link, newcomer.publish().id.device).unwrap();
    }
    let change = bob.invite(&both).unwrap();
    revoke(&crowd.g, &mut bob.ledger, &both[0]);
    let posts = link.posts.get();
    for _ in 0..2 {
        let held = bob.flush_one(&link);
        let is_held = matches!(&held, Err(Error::Unwelcome(request)) if *request == change);
        assert!(is_held, "{held:?}");
    }
    assert_eq!(link.posts.get(), posts);
    bob.read(&link);
    bob.client().withdraw(&change).unwrap();
    // The package of the other one serves again.
    bob.invite(&both[1..]).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.welcome().unwrap().unwrap();
    bob.flush(&link);
    carol.enter(&bob.log).unwrap();
}

/// The log shut the newcomer out, and the relay then hides the line that says why.
#[test]
fn no_welcome_leaves_by_a_directory_that_misses_a_revocation() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let carol = Newcomer::new(&crowd, CAROL);
    let to = [carol.publish().id.device.clone()];
    bob.take(&link, &to[0]).unwrap();
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.welcome().unwrap().unwrap();
    alice.read();
    revoke(&crowd.g, &mut alice.ledger, &to[0]);
    alice.announce();
    let before = std::mem::replace(&mut bob.ledger, alice.ledger.clone());
    bob.read(&link);
    bob.ledger = before;
    let posts = link.posts.get();
    for _ in 0..2 {
        let held = bob.flush_one(&link).map_err(only_group);
        assert_eq!(held.map(|_| ()), Err(group::Error::OlderDirectory));
    }
    assert_eq!(link.posts.get(), posts);
}

/// Its change counted for everyone. The relay then showed Bob a false directory, and he signed the
/// welcome by it: nobody else could judge it.
#[test]
fn no_welcome_leaves_that_was_signed_by_another_directory() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let carol = Newcomer::new(&crowd, CAROL);
    let to = [carol.publish().id.device.clone()];
    bob.take(&link, &to[0]).unwrap();
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    let right = longer(&crowd.g, &bob.ledger);
    bob.ledger = longer(&crowd.g, &bob.ledger);
    bob.welcome().unwrap().unwrap();
    bob.ledger = right;
    let posts = link.posts.get();
    for _ in 0..2 {
        for held in [bob.flush_one(&link).map(|_| ()), bob.welcome().map(|_| ())] {
            let held = held.map_err(only_group);
            assert!(
                matches!(held, Err(group::Error::Directory(Sight::Another { .. }))),
                "{held:?}"
            );
        }
        bob.reopen();
    }
    assert_eq!(link.posts.get(), posts);
}

#[test]
fn devices_come_in_whatever_interrupts_the_host() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let (agent, carol) = (Newcomer::new(&crowd, AGENT), Newcomer::new(&crowd, CAROL));
    let both = [agent.id.device.clone(), carol.id.device.clone()];
    let early = bob.invite(&both);
    assert!(matches!(early, Err(Error::NotTaken(device)) if device == both[0]));
    for newcomer in [&agent, &carol] {
        newcomer.publish().publish();
        // The relay hands a package out, and its answer is lost.
        link.lose.set(true);
        let lost = bob.take(&link, newcomer.id.device);
        assert!(matches!(lost, Err(Error::Transport)));
        restart(&mut bob, &link);
        for _ in 0..2 {
            bob.take(&link, newcomer.id.device).unwrap();
        }
        assert_eq!(newcomer.left(), 1);
    }
    let change = bob.invite(&both).unwrap();
    restart(&mut bob, &link);
    assert_eq!(bob.client().waiting_change().unwrap(), Some(change));
    assert_eq!(bob.welcome().unwrap(), None);
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    bob.reopen();
    assert_eq!(bob.read(&link).1, ["change"]);
    // From here on, nobody else can make the welcome.
    restart(&mut bob, &link);
    assert!(matches!(bob.invite(&both), Err(Error::Pending)));
    let welcome = bob.welcome().unwrap();
    assert!(welcome.is_some());
    restart(&mut bob, &link);
    assert_eq!(bob.welcome().unwrap(), welcome);
    bob.queue(b"hello").unwrap();
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["welcome", "sent"]);
    assert_eq!(bob.welcome().unwrap(), None);
    for newcomer in [&agent, &carol] {
        assert_eq!(newcomer.enter(&bob.log).unwrap(), [b"hello"]);
    }
    alice.read();
    let mut all: Vec<_> = alice.group.members().collect();
    let mut seen = bob.client().members().unwrap();
    all.sort();
    seen.sort();
    assert_eq!((all.len(), seen), (4, all));
    // It is in: no package is spent to know it.
    let again = bob.take(&link, carol.id.device);
    assert!(matches!(again, Err(Error::Group(group::Error::Invitation))));
    assert_eq!(carol.left(), 1);
    // Once it is out, it takes a new package to let it in again.
    alice.remove(carol.id.device);
    bob.read(&link);
    let served = bob.invite(std::slice::from_ref(carol.id.device));
    assert!(matches!(served, Err(Error::NotTaken(_))));
}

/// The welcome of a change that lost was seen by nobody.
#[test]
fn the_package_of_an_invitation_that_lost_serves_again() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let agent = Newcomer::new(&crowd, AGENT);
    let to = [agent.id.device.clone()];
    bob.take(&link, agent.publish().id.device).unwrap();
    // Someone else changes the group first.
    bob.invite(&to).unwrap();
    alice.let_in(crowd.id(CAROL));
    assert_eq!(bob.read(&link).1, ["change", "welcome"]);
    assert!(bob.flush_one(&link).unwrap().is_none());
    assert_eq!(bob.welcome().unwrap(), None);
    // The relay refuses the next one for good.
    let refused = bob.invite(&to).unwrap();
    let closed = r#"{"error_code":"entry_too_large","error":"","setting":"entry_bytes"}"#;
    assert_eq!(declined(&mut bob, &link, Some((413, closed))), refused);
    bob.read(&link);
    bob.client().withdraw(&refused).unwrap();
    assert_eq!(bob.welcome().unwrap(), None);
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.welcome().unwrap().unwrap();
    bob.flush(&link);
    bob.read(&link);
    assert_eq!(agent.enter(&bob.log).unwrap(), [b""; 0]);

    // One that is out of time for the relay is not kept: another one is needed.
    let laptop = Newcomer::new(&crowd, LAPTOP);
    let to = [laptop.id.device.clone()];
    bob.take(&link, laptop.publish().id.device).unwrap();
    bob.invite(&to).unwrap();
    crowd.g.world.faults().ahead.store(-3700, Relaxed);
    bob.flush_one(&link).unwrap().unwrap();
    crowd.g.world.faults().ahead.store(0, Relaxed);
    assert_eq!(bob.read(&link).1, ["Lifetime"]);
    assert_eq!(bob.welcome().unwrap(), None);
    assert!(matches!(bob.invite(&to), Err(Error::NotTaken(_))));
}

/// The relay chooses what it hands out.
#[test]
fn a_package_that_cannot_serve_is_not_kept() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let (agent, carol) = (Newcomer::new(&crowd, AGENT), Newcomer::new(&crowd, CAROL));
    let none = bob.take(&link, agent.id.device);
    assert!(matches!(none, Err(Error::Refused(why)) if why.error_code == Code::NoKeyPackage));
    agent.publish();
    let account = "account-2".to_owned().try_into().unwrap();
    let false_one = Taken { account, package: carol.package().package, last_resort: false };
    link.answer(200, &serde_json::to_string(&false_one).unwrap());
    let theirs = bob.take(&link, agent.id.device);
    assert!(matches!(theirs, Err(Error::Group(group::Error::Identity))));
    assert_eq!(role(&crowd.g, &bob.log, "account-2"), None);
    assert!(matches!(bob.invite(std::slice::from_ref(agent.id.device)), Err(Error::NotTaken(_))));
    bob.take(&link, agent.id.device).unwrap();
    assert_eq!(role(&crowd.g, &bob.log, "account-2"), Some(Role::Member));
    bob.invite(std::slice::from_ref(agent.id.device)).unwrap();
}

/// The relay gives the same answer again to the same request.
#[test]
fn a_package_that_cannot_serve_is_not_asked_for_again() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let (agent, carol) = (Newcomer::new(&crowd, AGENT), Newcomer::new(&crowd, CAROL));
    let packages = vec![carol.package(), agent.package()];
    let body = serde_json::to_vec(&Publish { packages }).unwrap();
    let (world, path) = (&crowd.g.world, "/v0/key-packages");
    assert_eq!(world.send(agent.id.device, "POST", path, Some(&body)).unwrap().status, 200);
    let theirs = bob.take(&link, agent.id.device);
    assert!(matches!(theirs, Err(Error::Group(group::Error::Identity))));
    bob.take(&link, agent.id.device).unwrap();
}

#[test]
fn an_invitation_takes_no_role_away() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let agent = Newcomer::new(&crowd, AGENT);
    let grant = serde_json::to_vec(&Grant { role: Role::Administrator }).unwrap();
    let path = format!("/v0/logs/{}/access/account-2", bob.log);
    let world = &crowd.g.world;
    assert_eq!(world.send(&crowd.g.admin.id, "PUT", &path, Some(&grant)).unwrap().status, 204);
    bob.take(&link, agent.publish().id.device).unwrap();
    assert_eq!(role(&crowd.g, &bob.log, "account-2"), Some(Role::Administrator));
}

/// The whole organisation reads a public channel: its list says who administers the log.
#[test]
fn nobody_is_added_to_the_list_of_a_public_channel() {
    let crowd = Crowd::new();
    let (g, link) = (&crowd.g, Link::new(&crowd.g, &crowd.g.admin.id));
    let agent = Newcomer::new(&crowd, AGENT);
    for (class, place) in [(Class::Public, None), (Class::Internal, Some(Role::Member))] {
        let (log, chain, p, group) = made(g, class);
        let mut alice = pair::host(g, crowd.id(0), log.clone(), &chain, p, group);
        alice.read(&link);
        alice.take(&link, agent.publish().id.device).unwrap();
        assert_eq!(role(g, &log, "account-2"), place);
    }
}

/// The numbers in the header of a welcome are not known when it is weighed.
#[test]
fn an_invitation_leaves_room_for_the_header_of_its_welcome() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let agent = Newcomer::new(&crowd, AGENT);
    let to = [agent.id.device.clone()];
    bob.take(&link, agent.publish().id.device).unwrap();
    bob.invite(&to).unwrap();
    bob.flush(&link);
    bob.read(&link);
    bob.welcome().unwrap().unwrap();
    bob.flush(&link);
    let entries = crowd.g.world.page(bob.id.device, &bob.log, 0).unwrap();
    let welcome = entries.last().unwrap();
    assert_eq!(welcome.kind, Kind::Welcome);
    let size = welcome.payload.as_bytes().len() as u64;

    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let agent = Newcomer::new(&crowd, AGENT);
    let to = [agent.id.device.clone()];
    link.entry_bytes.set(Some(size + 40));
    bob.take(&link, agent.publish().id.device).unwrap();
    assert!(matches!(bob.invite(&to), Err(Error::TooLarge)));
    link.entry_bytes.set(Some(size + 80));
    bob.read(&link);
    bob.invite(&to).unwrap();
}

/// Once the change counts, its devices are in the group, and only the welcome lets them read.
#[test]
fn an_invitation_that_is_too_large_is_not_started() {
    let crowd = Crowd::new();
    let (_, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let agent = Newcomer::new(&crowd, AGENT);
    let to = [agent.id.device.clone()];
    // The change alone would pass.
    link.entry_bytes.set(Some(42_000));
    bob.take(&link, agent.publish().id.device).unwrap();
    assert!(matches!(bob.invite(&to), Err(Error::TooLarge)));
    assert_eq!(bob.client().waiting_change().unwrap(), None);
    link.entry_bytes.set(None);
    bob.read(&link);
    bob.invite(&to).unwrap();
}

#[test]
fn a_request_to_come_in_ends_when_the_device_is_in_or_revoked() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    crowd.open(&bob.log);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let devices = [AGENT, CAROL].map(|who| crowd.id(who));
    for id in &devices {
        let (cites, request) = (Chain::start(&bob.log).position(), request());
        let env = Envelope { log: &bob.log, device: id.device, request: &request, cites };
        let header = Header { directory: Grown::point(&crowd.g.ledger), detail: Detail::Join };
        let author = Author { device: id.device, key: &id.pair.seed };
        let join = author.sign(&AwsLc, env, &header, vec![]).unwrap();
        crowd.g.world.post(id.device, &bob.log, &join).unwrap();
    }
    assert_eq!(bob.read(&link).1, ["join", "join"]);
    bob.reopen();
    let mut both = devices.map(|id| id.device.clone());
    both.sort();
    assert_eq!(bob.asking(), both);
    revoke(&crowd.g, &mut alice.ledger, &crowd.g.machine.id);
    let carol: &DeviceId = &crowd.carol.id;
    // The directory is enough, before the log says it, and the log is enough without it.
    let before = std::mem::replace(&mut bob.ledger, alice.ledger.clone());
    assert_eq!(bob.asking(), std::slice::from_ref(carol));
    alice.read();
    alice.announce();
    bob.read(&link);
    let after = std::mem::replace(&mut bob.ledger, before);
    assert_eq!(bob.asking().iter().collect::<Vec<_>>(), [carol]);
    bob.ledger = after;
    alice.let_in(crowd.id(CAROL));
    bob.read(&link);
    assert!(bob.asking().is_empty());
}
