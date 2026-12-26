//! Random orders, delays, refused changes and one dishonest administrator.
use proof_core::{
    awslc::AwsLc,
    client::{Change, Client, Directory, Mute},
    evil::Evil,
    relay::{Body, Draft, MemRelay, Relay},
};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

type C = Client<Evil<AwsLc>>;
const NAMES: [&str; 6] = ["a", "b", "c", "d", "e", "evil"];

/// A small seeded generator: only the order of events depends on it.
struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[derive(Default)]
struct Tally {
    commits: AtomicUsize,
    lost_races: AtomicUsize,
    cut_off: AtomicUsize,
    notes: AtomicUsize,
    resealed: AtomicUsize,
}

fn play(seed: u64, tally: &Tally) {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let tmp = tempfile::tempdir().unwrap();
    let dir = Directory::default();
    let open = |id: &str| -> C {
        Client::open(&tmp.path().join(id), id, Evil::new(), dir.clone()).unwrap()
    };
    let mut all: Vec<C> = NAMES.iter().map(|n| open(n)).collect();
    let mut relay = MemRelay::new();
    // d and e have no right over the group; evil has every right.
    all[0].create(&["a", "b", "c", "evil"].map(String::from).into()).unwrap();
    let kps = all[1..].iter().map(|c| c.key_package().unwrap()).collect();
    all[0].change(&mut relay, Change::Add(kps)).unwrap();
    let mut held: Vec<Draft> = vec![];
    let mut wanted = 0;

    for step in 0..60 {
        let i = dice.below(all.len());
        match dice.below(10) {
            0..=2 => drop(all[i].sync_some(&relay, dice.below(4)).unwrap()),
            3 | 4 => {
                if all[i].muted().unwrap().is_none() && all[i].group().unwrap().is_some() {
                    let sent = all[i].send(&mut relay, &format!("{seed}/{step}")).is_ok();
                    wanted += usize::from(sent);
                }
            }
            5 | 6 => {
                let evil = all.len() - 1;
                if dice.below(3) == 0 {
                    // The dishonest one reads first, to be sure to win the epoch.
                    all[evil].sync(&relay).unwrap();
                    all[evil].crypto.spoil_nth(dice.below(4) as isize);
                    if let Ok(d) = all[evil].propose(Change::Refresh) {
                        relay.append(d).unwrap();
                    }
                    all[evil].crypto.spoil_nth(-1);
                } else if let Ok(d) = all[i].propose(Change::Refresh) {
                    // From wherever the device stands, and published later.
                    held.push(d);
                }
            }
            7 => {
                if !held.is_empty() {
                    let d = held.swap_remove(dice.below(held.len()));
                    relay.append(d).unwrap();
                }
            }
            8 => {
                // Closed and opened again.
                let id = NAMES[i];
                let fresh = open(id);
                all[i] = fresh;
            }
            _ => {
                let mut junk = all[i].checkpoint().unwrap();
                junk.body = Body::Commit(vec![dice.below(256) as u8; dice.below(200)]);
                junk.sig = all[i].sign(&junk.to_sign());
                relay.append(junk).unwrap();
            }
        }
    }
    held.into_iter().for_each(|d| drop(relay.append(d).unwrap()));
    // Everyone reads to the end, and sends what is still queued.
    for _ in 0..2 {
        for c in &mut all {
            c.sync(&relay).unwrap();
            if c.muted().unwrap().is_none() {
                c.flush(&mut relay).unwrap();
            }
        }
    }
    for c in &all {
        c.sync(&relay).unwrap();
        match c.muted().unwrap() {
            None => {}
            Some(Mute::CutOff { author, .. }) if author == "evil" => {
                tally.cut_off.fetch_add(1, Ordering::SeqCst);
            }
            other => panic!("seed {seed}: {} is muted by {other:?}", c.id),
        }
    }
    if std::env::var("TRACE").is_ok() {
        for e in &relay.log {
            let (kind, epoch) = match &e.draft.body {
                Body::Commit(b) => ("commit", b.get(24..32).map(<[u8]>::to_vec)),
                Body::App(_) => ("note", None),
                Body::Welcome { .. } => ("welcome", None),
                _ => ("other", None),
            };
            println!("{:3} {:5} {kind:8} {} {epoch:?}", e.seq, e.draft.author, e.draft.uid);
        }
        for c in &all {
            println!("{} {:?} {:?}", c.id, c.state().0, &c.state().1[..4]);
        }
    }
    let commits = relay.log.iter().filter(|e| matches!(e.draft.body, Body::Commit(_))).count();
    let epoch = {
        let up: Vec<_> = all.iter().filter(|c| c.muted().unwrap().is_none()).collect();
        let first = up[0].state();
        for c in &up {
            assert_eq!(c.state(), first, "seed {seed}: {} differs from {}", c.id, up[0].id);
            assert_eq!(c.notes(), up[0].notes(), "seed {seed}: notes of {}", c.id);
        }
        assert_eq!(up[0].notes().len(), wanted, "seed {seed}: a note is missing or doubled");
        first.0 as usize
    };
    tally.commits.fetch_add(epoch, Ordering::SeqCst);
    tally.lost_races.fetch_add(commits - epoch, Ordering::SeqCst);
    tally.notes.fetch_add(wanted, Ordering::SeqCst);
    let sealed = relay.log.iter().filter(|e| matches!(e.draft.body, Body::App(_))).count();
    tally.resealed.fetch_add(sealed, Ordering::SeqCst);

    // Those who were cut off come back, and the group is whole again.
    let chief = all.iter().position(|c| NAMES[..3].contains(&&*c.id) && c.muted().unwrap().is_none());
    let Some(chief) = chief else { return };
    for i in 0..all.len() {
        if all[i].muted().unwrap().is_some() {
            let kp = Box::new(all[i].key_package().unwrap());
            all[chief].change(&mut relay, Change::Replace(NAMES[i].into(), kp)).unwrap();
        }
    }
    let end = all[chief].state();
    for c in &all {
        c.sync(&relay).unwrap();
        assert_eq!((c.muted().unwrap(), c.state()), (None, end.clone()), "seed {seed}: {}", c.id);
    }
}

#[test]
fn random_histories_converge() {
    let runs: u64 = std::env::var("RUNS").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    let from: u64 = std::env::var("FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let (next, tally) = (AtomicU64::new(from), Tally::default());
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::SeqCst);
                    if seed >= from + runs {
                        return;
                    }
                    play(seed, &tally);
                }
            });
        }
    });
    let n = |a: &AtomicUsize| a.load(Ordering::SeqCst);
    println!(
        "{runs} histories: {} epochs, {} refused or late commits, {} notes, {} devices cut off and back",
        n(&tally.commits),
        n(&tally.lost_races),
        n(&tally.notes),
        n(&tally.cut_off)
    );
    assert!(n(&tally.lost_races) > 0 && n(&tally.cut_off) > 0, "the dice were too kind");
}
