//! Homes that open and end in any order, and stops that are typed at any time, by the rules of
//! `docs/home.md`.

use super::world::*;
use agora::room::Dropped;
use agora_contract::{message::Content, policy::Class};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

struct Homes {
    world: World,
    /// Those that this device came in, and that are not over.
    open: Vec<usize>,
    /// A stop was typed here, and no home has shown it since.
    is_untold: bool,
    said: Vec<String>,
}

impl Homes {
    fn new(seed: u64) -> Self {
        let mut world = World::new(seed);
        // The other channels do not matter.
        world.logs.truncate(1);
        world.keepers.truncate(1);
        // Each keeper stops often, so that what they do interleaves.
        world.breaks = 4;
        Self { world, open: vec![], is_untold: false, said: vec![format!("seed {seed}")] }
    }
    fn why(&self) -> String {
        self.said.join("\n")
    }

    /// What the keepers read, and what follows from it.
    fn follows(&mut self) {
        for (_, did) in std::mem::take(&mut self.world.did) {
            let Did::Came(h, at) = did else { continue };
            if !self.open.contains(&h) {
                self.open.push(h);
            }
            // This device writes nothing else in these homes.
            let is_its = matches!(self.world.logs[h].lines[at as usize - 1].put, Put::Mine(..));
            self.is_untold &= !is_its;
            let what = if is_its { "the stop of this machine" } else { "an entry" };
            self.said.push(format!("    home {h} reads {at}: {what}"));
        }
        let is_stopped = self.world.book.is_stopped();
        assert!(is_stopped || !self.is_untold, "it goes on after a stop: {}", self.why());
        assert!(is_stopped || self.open.len() == 1, "it has no home, or two: {}", self.why());
    }

    fn opens(&mut self) -> usize {
        let name = format!("home-{}", self.world.logs.len());
        self.world.open(&name, Class::Restricted, &[OWNER, ME])
    }
    fn closes(&mut self, h: usize) {
        self.world.out(h);
        self.open.retain(|one| *one != h);
    }
    fn confirms(&mut self, h: usize, after: u64) {
        let free = json!({"preset": "autonomous", "limits": {"default": {"ask": []}}});
        self.world.confirms(h, free, after, OWNER);
    }
    fn step(&mut self) {
        self.world.later(1);
        let h = self.world.dice.roll(self.world.logs.len());
        let (is_open, tip) = (self.open.contains(&h), self.world.logs[h].tip());
        let said = match self.world.dice.roll(16) {
            0 if self.world.logs.len() < 5 => format!("the owner opens home {}", self.opens()),
            1 if is_open => {
                self.closes(h);
                format!("home {h} is over")
            }
            2 if is_open => {
                self.closes(h);
                self.world.back(h);
                format!("this device is put out of home {h}, and comes back")
            }
            3 => {
                self.world.act(|book, given| book.halt(given));
                self.is_untold = true;
                "a stop is typed here".into()
            }
            4 => {
                self.world.says(h, OWNER, Content::Stop, "Stop.", vec![]);
                format!("the owner stops the agent in home {h}")
            }
            5..=7 => {
                let after =
                    if self.world.dice.chance(3) { tip.saturating_sub(2).max(1) } else { tip };
                self.confirms(h, after);
                format!("the owner confirms in home {h}, after {after}")
            }
            8 => {
                self.world.restart();
                "the daemon starts again".into()
            }
            9 => {
                // The relay refuses for good what has not left.
                let has = &mut self.world.keepers[h].outbox;
                let Some(i) = has.iter().position(|out| !out.3) else { return };
                let (request, log) = (has.remove(i).0, self.world.logs[h].id.clone());
                let refused = Dropped::Refused;
                self.world.act(|book, given| book.dropped(&log, &request, refused, given)).unwrap();
                format!("the relay refuses the stop in home {h}")
            }
            _ => {
                self.world.turn(h);
                format!("the keeper of home {h} works")
            }
        };
        self.said.push(said);
        self.follows();
    }

    fn rests(&mut self) {
        self.world.settle();
        self.follows();
    }
    /// One home stays, where the owner confirms after all that it shows. Then they move.
    fn ends(&mut self) {
        self.world.breaks = 0;
        // A stop that was refused is tried again.
        self.world.restart();
        self.rests();
        while self.open.len() > 1 {
            self.closes(self.open[0]);
        }
        if self.open.is_empty() {
            self.opens();
        }
        self.rests();
        assert!(!self.is_untold, "nobody hears of the stop: {}", self.why());
        let h = self.open[0];
        self.confirms(h, self.world.logs[h].tip());
        self.rests();
        assert!(!self.world.book.is_stopped(), "it never goes on: {}", self.why());
        self.closes(h);
        let next = self.opens();
        self.confirms(next, 1);
        self.rests();
        assert!(!self.world.book.is_stopped(), "a stop comes back: {}", self.why());
    }
}

#[test]
fn a_stop_holds_whatever_the_homes_do() {
    let next = AtomicU64::new(1);
    // More of them with `STORIES=20000`.
    let last: u64 = std::env::var("STORIES").map_or(1000, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let draw = || Some(next.fetch_add(1, Relaxed)).filter(|seed| *seed <= last);
                for seed in std::iter::from_fn(draw) {
                    let mut homes = Homes::new(seed);
                    (0..60).for_each(|_| homes.step());
                    homes.ends();
                }
            });
        }
    });
}
