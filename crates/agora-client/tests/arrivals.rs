//! What a device keeps at the relay so that others can let it in.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Arrivals, Client, Error, Transport};
use agora_contract::relay::{Publish, Stock, Take, Taken};
use agora_core::group::Identity;
use common::{Grown, clock, request};
use openmls_traits::random::OpenMlsRand;
use pair::{Link, pair, people, root};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
};

const STOCK: &str = "/v0/key-packages";
const DAY: u64 = 24 * 3600;

/// The relay of a device, and what the device published there.
struct Seen<'a> {
    link: Link<'a>,
    sent: RefCell<Vec<Publish>>,
    /// The relay says each time that nothing is left.
    empty: Cell<bool>,
}
impl<'a> Seen<'a> {
    fn new(g: &'a Grown, id: &'a Identity<'_>) -> Self {
        Self { link: Link::new(g, id.device), sent: RefCell::default(), empty: Cell::default() }
    }
    /// How many different packages were sent: those that serve once, and of last resort.
    fn sent(&self) -> (usize, usize) {
        let sent = self.sent.borrow();
        let all = sent.iter().flat_map(|some| &some.packages);
        let all: BTreeSet<_> = all.map(|p| (p.last_resort, p.package.as_bytes())).collect();
        let last = all.iter().filter(|(last_resort, _)| *last_resort).count();
        (all.len() - last, last)
    }
}
impl Transport for Seen<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        if path == STOCK && body.is_none() && self.empty.get() {
            return Ok((200, br#"{"available":0,"last_resort":false}"#.to_vec()));
        }
        if let (STOCK, Some(body)) = (path, body) {
            self.sent.borrow_mut().push(serde_json::from_slice(body).unwrap());
        }
        self.link.request(method, path, body)
    }
}

struct Device<'a> {
    id: Identity<'a>,
    dir: PathBuf,
    key: [u8; 32],
    arrivals: Option<Arrivals>,
}
impl<'a> Device<'a> {
    fn new(id: Identity<'a>) -> Self {
        let (dir, key) = (root(), AwsLc.random_array().unwrap());
        let arrivals = Some(Arrivals::create(&dir, key, id.device.clone()).unwrap());
        Self { id, dir, key, arrivals }
    }
    fn reopen(&mut self) {
        self.arrivals = None;
        self.arrivals = Some(Arrivals::open(&self.dir, self.key, self.id.device.clone()).unwrap());
    }
    fn publish(&mut self, relay: &Seen, now: u64) -> Result<Stock, Error> {
        self.arrivals.as_mut().unwrap().publish(relay, &self.id, now)
    }
}
fn take(g: &Grown, of: &Identity<'_>) -> Taken {
    let take = Take { request: request(), device: of.device.clone() };
    let body = serde_json::to_vec(&take).unwrap();
    let answer = g.world.send(&g.admin.id, "POST", "/v0/key-packages/take", Some(&body)).unwrap();
    serde_json::from_slice(&answer.body).unwrap()
}
fn full() -> Stock {
    Stock { available: 16u8.into(), last_resort: true }
}

#[test]
fn a_device_keeps_a_stock_at_the_relay() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let relay = Seen::new(&g, &bob);
    let mut device = Device::new(people(&g).1);
    let now = clock();
    for _ in 0..2 {
        assert_eq!(device.publish(&relay, now).unwrap(), full());
        assert_eq!(relay.sent(), (16, 1));
    }
    for _ in 0..3 {
        assert!(!take(&g, &bob).last_resort);
    }
    assert_eq!(device.publish(&relay, now).unwrap(), full());
    assert_eq!(relay.sent(), (19, 1));
    for _ in 0..16 {
        assert!(!take(&g, &bob).last_resort);
    }
    assert!(take(&g, &bob).last_resort);
}

/// The private halves were stored first, so the same packages leave again.
#[test]
fn an_interrupted_publication_goes_on_with_the_same_packages() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    for reached in [true, false] {
        let relay = Seen::new(&g, &bob);
        let mut device = Device::new(people(&g).1);
        if reached {
            relay.link.lose.set(true);
        } else {
            relay.link.answer(502, "<html>down for a moment</html>");
        }
        assert!(matches!(device.publish(&relay, clock()), Err(Error::Transport)));
        device.reopen();
        assert_eq!(device.publish(&relay, clock()).unwrap(), full());
        assert_eq!((relay.sent(), relay.sent.borrow().len()), ((16, 1), 2));
        while !take(&g, &bob).last_resort {}
    }
}

#[test]
fn a_relay_that_always_asks_for_more_does_not_fill_the_store() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let relay = Seen::new(&g, &bob);
    let mut device = Device::new(people(&g).1);
    relay.empty.set(true);
    for _ in 0..6 {
        device.publish(&relay, clock()).unwrap();
    }
    assert_eq!(relay.sent(), (64, 1));
    // The one of last resort leaves again each time that the relay does not have it.
    let sent = relay.sent.borrow();
    let last = |some: &&Publish| some.packages.iter().any(|package| package.last_resort);
    assert_eq!(sent.iter().filter(last).count(), 6);
}

/// The relay hands a package out for 28 days, and the one of last resort for less.
#[test]
fn what_grows_old_is_replaced() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let relay = Seen::new(&g, &bob);
    let mut device = Device::new(people(&g).1);
    let start = clock();
    let steps = [
        (0, (16, 1)),
        (13, (16, 1)),
        (15, (16, 2)),
        (29, (32, 3)),
        (100, (48, 4)),
        (130, (64, 5)),
        // Those of the first days left the store, which would be full otherwise.
        (160, (80, 6)),
    ];
    for (days, sent) in steps {
        g.world.faults().ahead.store((days * DAY) as i64, Relaxed);
        assert_eq!(device.publish(&relay, start + days * DAY).unwrap(), full(), "{days}");
        assert_eq!(relay.sent(), sent, "{days}");
    }
}

/// They are out of their time for the relay, and those they let in could still be opened.
#[test]
fn packages_that_never_left_are_made_again_once_they_are_old() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let relay = Seen::new(&g, &bob);
    let mut device = Device::new(people(&g).1);
    let start = clock();
    relay.link.answer(502, "<html>down for a moment</html>");
    assert!(matches!(device.publish(&relay, start), Err(Error::Transport)));
    g.world.faults().ahead.store((29 * DAY) as i64, Relaxed);
    assert_eq!(device.publish(&relay, start + 29 * DAY).unwrap(), full());
}

#[test]
fn a_publication_stays_under_the_ceiling_of_the_relay() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let relay = Seen::new(&g, &bob);
    relay.link.entry_bytes.set(Some(50_000));
    assert_eq!(Device::new(people(&g).1).publish(&relay, clock()).unwrap(), full());
    assert_eq!(relay.sent(), (16, 1));
    let sent = relay.sent.borrow();
    let size = |some: &Publish| some.packages.iter().map(|p| p.package.as_bytes().len()).sum();
    let sizes: Vec<usize> = sent.iter().map(size).collect();
    assert!(sizes.iter().all(|size| *size <= 50_000), "{sizes:?}");
    assert!(sizes.len() < 17, "one by one: {sizes:?}");
}

#[test]
fn the_store_of_arrivals_belongs_to_one_device() {
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let mut device = Device::new(people(&g).1);
    let theirs = Seen::new(&g, &alice);
    assert!(matches!(device.publish(&theirs, clock()), Err(Error::WrongDevice)));
    let ours = Seen::new(&g, &bob);
    let forged = device.arrivals.as_mut().unwrap().publish(&ours, &alice, clock());
    assert!(matches!(forged, Err(Error::WrongDevice)));
    device.arrivals = None;
    let (dir, key, id) = (&device.dir, device.key, bob.device);
    let open = |dir: &Path, id: &_| Arrivals::open(dir, key, Clone::clone(id));
    assert!(matches!(open(dir, alice.device), Err(Error::Authentication)));
    assert!(matches!(Arrivals::create(dir, key, id.clone()), Err(Error::Exists)));
    // Nor is it the store of a channel, or the reverse.
    let pair::Pair { log, chain, b, second, .. } = pair(&g);
    let channel = root();
    let at = chain.position();
    drop(Client::create(&channel, key, id.clone(), at, b, second).unwrap());
    assert!(matches!(open(&channel, id), Err(Error::Authentication)));
    assert!(matches!(Client::open(dir, key, id.clone(), log), Err(Error::Authentication)));
    open(dir, id).unwrap();
}
